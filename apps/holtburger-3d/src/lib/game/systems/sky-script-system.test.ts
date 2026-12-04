import { describe, expect, it, vi } from "vitest";
import { sceneVector3 } from "../../assets/ac-frame";
import type { DatAssetId } from "../game-types";
import {
	SkyScriptSystem,
	type SkyScriptSystemDependencies,
} from "./sky-script-system";
import { clientEnvironmentFixture } from "../../../client/settings/environment.test-support";
import { resolveSceneEnvironment } from "../environment/scene-environment";
import type { SkyBehaviorTarget } from "../environment/sky-behavior-targets";
import {
	INACTIVE_WINTER_SNOWFALL,
	winterSnowBehaviorTargetId,
	type WinterSnowfallState,
} from "../environment/winter-weather";
import { HostCommandError } from "../../host/host-command-result";

function fixture() {
	const environment = resolveSceneEnvironment(clientEnvironmentFixture(), {
		dayIndex: 0,
		timeOfDay: 0.5,
		dayGroupOverride: 0,
	});
	if (environment.sky === null) throw new Error("Fixture must author a sky");
	const sky = {
		...environment.sky,
		objects: environment.sky.objects.map((object) => ({
			...object,
			particleEffectId: "0x33000001",
		})),
	};
	const release = vi.fn();
	const dependencies: SkyScriptSystemDependencies = {
		onFailure: vi.fn(),
		acquireClosure: async () => ({
			rootId: "0x33000001",
			scripts: new Map(),
			release,
		}),
		acquireEmitter: async () => {
			throw new Error("Fixture script has no emitters");
		},
		installMeshes: vi.fn(async () => {}),
		installScript: vi.fn(),
		removeScript: vi.fn(),
		registerTarget: vi.fn(),
		unregisterTarget: vi.fn(),
		viewerOrigin: () => {
			throw new Error("Retired target must not resolve a position");
		},
		clock: () => 0,
	};
	return { sky, release, dependencies };
}

describe("SkyScriptSystem retirement", () => {
	it("holds a refused source until explicit retry, then activates without a frame-driven request storm", async () => {
		const { sky, release, dependencies } = fixture();
		const acquireClosure = vi
			.fn(dependencies.acquireClosure)
			.mockRejectedValueOnce(
				new HostCommandError({
					code: "application_error",
					message: "Missing sky script",
					resource: {
						kind: "missing",
						namespace: "eor/portal",
						file_id: 0x33000001,
					},
				}),
			);
		const onFailure = vi.fn();
		const system = new SkyScriptSystem({
			...dependencies,
			acquireClosure,
			onFailure,
		});
		system.sync(sky, true);
		await vi.waitFor(() => expect(onFailure).toHaveBeenCalled());
		for (let i = 0; i < 10; i++) system.sync(sky, true);
		expect(acquireClosure).toHaveBeenCalledTimes(1);
		expect(system.activeCount).toBe(0);
		system.retryFailed();
		system.sync(sky, true);
		await vi.waitFor(() => expect(system.activeCount).toBeGreaterThan(0));
		expect(acquireClosure).toHaveBeenCalledTimes(2);
		await system.destroy();
		expect(release).toHaveBeenCalledOnce();
	});
	it("drains borrowed mesh installation before releasing assets without activating stale targets", async () => {
		const { sky, release, dependencies } = fixture();
		let finish: (() => void) | undefined;
		let started: (() => void) | undefined;
		const installing = new Promise<void>((resolve) => {
			started = resolve;
		});
		const system = new SkyScriptSystem({
			...dependencies,
			installMeshes: () =>
				new Promise<void>((resolve) => {
					finish = resolve;
					started?.();
				}),
		});
		system.sync(sky, true);
		await installing;
		let retired = false;
		const retirement = system.destroy().then(() => {
			retired = true;
		});
		await Promise.resolve();
		expect(retired).toBe(false);
		if (finish === undefined) throw new Error("Mesh preparation did not start");
		finish();
		await retirement;
		expect(release).toHaveBeenCalledOnce();
		expect(dependencies.installScript).not.toHaveBeenCalled();
		expect(dependencies.registerTarget).not.toHaveBeenCalled();
	});

	it("retries closure preparation after a failed acquisition", async () => {
		const { sky, release, dependencies } = fixture();
		const acquireClosure = vi
			.fn(dependencies.acquireClosure)
			.mockRejectedValueOnce(new Error("closure temporarily unavailable"));
		const onFailure = vi.fn();
		const system = new SkyScriptSystem({
			...dependencies,
			acquireClosure,
			onFailure,
		});
		system.sync(sky, true);
		await vi.waitFor(() => expect(onFailure).toHaveBeenCalled());
		system.sync(sky, true);
		await vi.waitFor(() => expect(system.activeCount).toBeGreaterThan(0));
		expect(acquireClosure).toHaveBeenCalledTimes(2);
		await system.destroy();
		expect(release).toHaveBeenCalledOnce();
	});

	it("reports asynchronous preparation failure through the runtime error port", async () => {
		const { sky, release, dependencies } = fixture();
		const failure = new Error("mesh preparation failed");
		let report: (() => void) | undefined;
		const reported = new Promise<void>((resolve) => {
			report = resolve;
		});
		const onFailure = vi.fn(() => report?.());
		const system = new SkyScriptSystem({
			...dependencies,
			onFailure,
			installMeshes: async () => {
				throw failure;
			},
		});
		system.sync(sky, true);
		await reported;
		expect(onFailure).toHaveBeenCalledWith(failure);
		expect(release).toHaveBeenCalledOnce();
		await system.destroy();
	});

	it("suppresses weather rain scripts and reconciles world-grid winter snowfall anchors", async () => {
		const { sky, dependencies } = fixture();
		const weatherSky = {
			...sky,
			dayGroupName: "Rainy",
			objects: [
				{
					...sky.objects[0]!,
					authoredIndex: 0,
					particleEffectId: "0x33000453",
					placement: {
						kind: "weather" as const,
						pass: "after-landscape" as const,
						clampedHeight: null,
					},
				},
			],
		};
		const registered = new Map<string, SkyBehaviorTarget>();
		const system = new SkyScriptSystem({
			...dependencies,
			acquireClosure: async (scriptId) => ({
				rootId: scriptId,
				scripts: new Map(),
				release: vi.fn(),
			}),
			registerTarget: (targetId, target) => {
				registered.set(targetId, target);
			},
			unregisterTarget: (targetId) => {
				registered.delete(targetId);
			},
			viewerOrigin: () => sceneVector3([100, 25, -200]),
		});

		const snowScript = "0x33000113" as DatAssetId;
		const anchorA = winterSnowBehaviorTargetId(0, 0);
		const anchorB = winterSnowBehaviorTargetId(1, 0);
		const anchorC = winterSnowBehaviorTargetId(2, 0);

		const winterActive: WinterSnowfallState = {
			suppressRain: true,
			scriptId: snowScript,
			anchors: [
				{
					cellX: 0,
					cellZ: 0,
					targetId: anchorA,
					worldX: 7,
					worldZ: -7,
					heightOffset: -2,
				},
				{
					cellX: 1,
					cellZ: 0,
					targetId: anchorB,
					worldX: 21,
					worldZ: -7,
					heightOffset: -2,
				},
			],
		};

		// Activate winter snowfall: rain script is suppressed, both snow anchors activate.
		system.sync(weatherSky, true, winterActive);
		await vi.waitFor(() => expect(system.activeCount).toBe(2));
		expect([...registered.keys()].sort()).toEqual([anchorA, anchorB].sort());
		expect(registered.get(anchorA)?.originOf()).toEqual([7, 23, -7]);
		expect(registered.get(anchorA)?.particleDomain).toBe("exterior");
		expect(registered.get(anchorB)?.particleDomain).toBe("exterior");

		// Shift grid by one cell: anchorA retires, anchorB stays live, anchorC activates.
		system.sync(weatherSky, true, {
			...winterActive,
			anchors: [
				winterActive.anchors[1]!,
				{
					cellX: 2,
					cellZ: 0,
					targetId: anchorC,
					worldX: 35,
					worldZ: -7,
					heightOffset: -2,
				},
			],
		});
		await vi.waitFor(() => expect(registered.has(anchorC)).toBe(true));
		expect(registered.has(anchorA)).toBe(false);
		expect(registered.has(anchorB)).toBe(true);

		// Turning off winter snowfall tears down all snow anchors and restores rain script.
		system.sync(weatherSky, true, INACTIVE_WINTER_SNOWFALL);
		await vi.waitFor(() => expect(registered.has("sky-object:0:0")).toBe(true));
		expect(registered.get("sky-object:0:0")?.particleDomain).toBe("sky");
		expect(registered.has(anchorB)).toBe(false);
		expect(registered.has(anchorC)).toBe(false);
		expect(system.activeCount).toBe(1);

		await system.destroy();
	});
});
