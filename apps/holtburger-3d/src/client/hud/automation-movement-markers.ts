import equal from "fast-deep-equal";
import {
	sceneVec3,
	sceneVector3,
	type SceneVector3,
} from "../../lib/assets/ac-frame";
import { createLandblockWorldOrigin } from "../../lib/game/landblocks";
import { Vec3 } from "../../lib/game/math/types";
import type { WorldMarkerInput } from "../../lib/game/renderer/renderer";
import type { ScenePlacement } from "../../lib/game/scene";
import type { TerrainSurfaceSample } from "../../lib/game/terrain/terrain-surface";
import type { ClientAutomationMovementTargets } from "../session/host-contract";
import { CLIENT_TUNING } from "../settings/tuning";

type AutomationMovementMarkerTuning =
	(typeof CLIENT_TUNING)["automationMovementMarkers"];

/** Narrow runtime surface required to project live automation movement markers into world space. */
export interface AutomationMovementMarkerSource {
	spawnedEntityPlacement(guid: number): ScenePlacement | null;
	queryOutdoorTerrainSurface?(point: Vec3): TerrainSurfaceSample | null;
}

const EMPTY_MARKERS: readonly WorldMarkerInput[] = [];
const EMPTY_TARGETS: ClientAutomationMovementTargets = {
	steering: null,
	targetedJump: null,
};
const UP_NORMAL = sceneVector3([0, 1, 0]);
const VERTICAL_NORMAL_THRESHOLD = 0.99;

function clamp(value: number, min: number, max: number): number {
	return Math.max(min, Math.min(max, value));
}

function normalizeNormal(
	normal: readonly [number, number, number],
): SceneVector3 {
	const length = Math.hypot(normal[0], normal[1], normal[2]);
	if (!Number.isFinite(length) || length <= 1e-5) {
		return UP_NORMAL;
	}
	return sceneVector3([
		normal[0] / length,
		normal[1] / length,
		normal[2] / length,
	]);
}

function vec3Equal(
	left: readonly [number, number, number],
	right: readonly [number, number, number],
): boolean {
	return left[0] === right[0] && left[1] === right[1] && left[2] === right[2];
}

function markerListsEqual(
	left: readonly WorldMarkerInput[],
	right: readonly WorldMarkerInput[],
): boolean {
	if (left.length !== right.length) return false;
	for (let i = 0; i < left.length; i += 1) {
		const a = left[i];
		const b = right[i];
		if (a === undefined || b === undefined) return false;
		if (
			a.shape !== b.shape ||
			a.pending !== b.pending ||
			a.radius !== b.radius ||
			a.renderScopeKey !== b.renderScopeKey ||
			a.position.x !== b.position.x ||
			a.position.y !== b.position.y ||
			a.position.z !== b.position.z ||
			!vec3Equal(a.normal, b.normal) ||
			a.color[0] !== b.color[0] ||
			a.color[1] !== b.color[1] ||
			a.color[2] !== b.color[2] ||
			a.color[3] !== b.color[3]
		) {
			return false;
		}
	}
	return true;
}

/**
 * Resolves active core-owned automation movement targets (`move-to`, `approach`, `follow`,
 * `jump-to`) into world-space ground rings for `WebGL2WorldMarkerPass`.
 *
 * Keeps steady frames allocation-free: static targets resolve terrain once when resident, and
 * entity-tracking rings reuse their prior snapshot when the target's rendered pose is unchanged.
 */
export class AutomationMovementMarkersStore {
	readonly #tuning: AutomationMovementMarkerTuning;
	#targets: ClientAutomationMovementTargets = EMPTY_TARGETS;
	#cached: readonly WorldMarkerInput[] = EMPTY_MARKERS;
	#dirty = false;
	#awaitingTerrain = false;
	readonly #scratchPoint = new Vec3(0, 0, 0);

	constructor(
		tuning: AutomationMovementMarkerTuning = CLIENT_TUNING.automationMovementMarkers,
	) {
		this.#tuning = tuning;
	}

	/** Replace the active automation movement targets; returns true if the semantic level changed. */
	setTargets(targets: ClientAutomationMovementTargets): boolean {
		if (equal(this.#targets, targets)) return false;
		this.#targets = targets;
		this.#dirty = true;
		this.#awaitingTerrain = false;
		return true;
	}

	/** Clear all active automation movement markers (e.g. portal transition, disconnect, resync). */
	clear(): boolean {
		return this.setTargets(EMPTY_TARGETS);
	}

	/**
	 * Produce the current world markers for this frame against a live runtime, preserving
	 * referential identity whenever the resolved rings have not changed.
	 */
	snapshot(
		source: AutomationMovementMarkerSource,
	): readonly WorldMarkerInput[] {
		const { steering, targetedJump } = this.#targets;
		if (steering === null && targetedJump === null) {
			this.#dirty = false;
			this.#awaitingTerrain = false;
			this.#cached = EMPTY_MARKERS;
			return this.#cached;
		}

		const tracksDynamicEntity =
			steering !== null &&
			(steering.kind === "approach" || steering.kind === "follow");
		if (!this.#dirty && !this.#awaitingTerrain && !tracksDynamicEntity) {
			return this.#cached;
		}

		const next: WorldMarkerInput[] = [];
		let awaitingTerrain = false;

		if (steering !== null) {
			if (steering.kind === "move-to") {
				const resolved = this.#resolveOutdoorOrIndoorPoint(
					steering.position,
					steering.renderScopeKey,
					UP_NORMAL,
					true,
					source,
				);
				awaitingTerrain ||= resolved.awaitingTerrain;
				next.push({
					shape: "target",
					pending: true,
					color: this.#tuning.moveToColor,
					normal: resolved.normal,
					position: resolved.position,
					radius: clamp(
						steering.arrivalDistance,
						this.#tuning.moveToMinRadius,
						this.#tuning.moveToMaxRadius,
					),
					renderScopeKey: steering.renderScopeKey,
				});
			} else {
				const placement = source.spawnedEntityPlacement(steering.guid);
				if (placement !== null) {
					const origin = createLandblockWorldOrigin(placement.landblockId);
					const x = origin.x + placement.localTransform.m41;
					const y = origin.y + placement.localTransform.m42;
					const z = origin.z + placement.localTransform.m43;
					const renderScopeKey = placement.envCellId ?? "outdoor";
					let normal = UP_NORMAL;
					if (
						placement.envCellId === null &&
						source.queryOutdoorTerrainSurface !== undefined
					) {
						this.#scratchPoint.x = x;
						this.#scratchPoint.y = y;
						this.#scratchPoint.z = z;
						const sample = source.queryOutdoorTerrainSurface(
							this.#scratchPoint,
						);
						if (
							sample !== null &&
							Math.abs(y - sample.height) <=
								this.#tuning.terrainSnapToleranceMeters
						) {
							normal = sample.normal;
						}
					}
					const settled = steering.kind === "follow" && steering.settled;
					next.push({
						shape: "target",
						pending: !settled,
						color:
							steering.kind === "approach"
								? this.#tuning.approachColor
								: settled
									? this.#tuning.followSettledColor
									: this.#tuning.followActiveColor,
						normal,
						position: sceneVec3(new Vec3(x, y, z)),
						radius: this.#tuning.entityRadius,
						renderScopeKey,
					});
				}
			}
		}

		if (targetedJump !== null) {
			const authoredNormal = normalizeNormal(targetedJump.normal);
			const allowTerrainSnap = authoredNormal[1] >= VERTICAL_NORMAL_THRESHOLD;
			const resolved = this.#resolveOutdoorOrIndoorPoint(
				targetedJump.position,
				targetedJump.renderScopeKey,
				authoredNormal,
				allowTerrainSnap,
				source,
			);
			awaitingTerrain ||= resolved.awaitingTerrain;
			next.push({
				shape: "target",
				pending: true,
				color: this.#tuning.jumpToColor,
				normal: resolved.normal,
				position: resolved.position,
				radius: this.#tuning.jumpToRadius,
				renderScopeKey: targetedJump.renderScopeKey,
			});
		}

		this.#dirty = false;
		this.#awaitingTerrain = awaitingTerrain;
		if (next.length === 0) {
			this.#cached = EMPTY_MARKERS;
			return this.#cached;
		}
		if (!markerListsEqual(this.#cached, next)) {
			this.#cached = next;
		}
		return this.#cached;
	}

	#resolveOutdoorOrIndoorPoint(
		position: readonly [number, number, number],
		renderScopeKey: string,
		fallbackNormal: SceneVector3,
		allowTerrainSnap: boolean,
		source: AutomationMovementMarkerSource,
	): {
		readonly position: ReturnType<typeof sceneVec3>;
		readonly normal: SceneVector3;
		readonly awaitingTerrain: boolean;
	} {
		const [x, y, z] = position;
		if (
			!allowTerrainSnap ||
			renderScopeKey !== "outdoor" ||
			source.queryOutdoorTerrainSurface === undefined
		) {
			return {
				position: sceneVec3(new Vec3(x, y, z)),
				normal: fallbackNormal,
				awaitingTerrain: false,
			};
		}

		this.#scratchPoint.x = x;
		this.#scratchPoint.y = y;
		this.#scratchPoint.z = z;
		const sample = source.queryOutdoorTerrainSurface(this.#scratchPoint);
		if (sample === null) {
			return {
				position: sceneVec3(new Vec3(x, y, z)),
				normal: fallbackNormal,
				awaitingTerrain: true,
			};
		}

		// Outdoor MoveTo callers may supply z = 0 when terrain was not resident; snap unspecified,
		// buried, or near-ground points onto the terrain triangle while preserving elevated bridges
		// and balconies above the terrain surface.
		const shouldSnapToTerrain =
			y === 0 || y <= sample.height + this.#tuning.terrainSnapToleranceMeters;

		if (shouldSnapToTerrain) {
			return {
				position: sceneVec3(new Vec3(x, sample.height, z)),
				normal: sample.normal,
				awaitingTerrain: false,
			};
		}
		return {
			position: sceneVec3(new Vec3(x, y, z)),
			normal: fallbackNormal,
			awaitingTerrain: false,
		};
	}
}
