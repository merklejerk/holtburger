import type { LandblockOwnerId } from "../game-types";
import {
	getLandblockCoordinates,
	OUTDOOR_LANDBLOCK_WORLD_SIZE,
} from "../landblocks";
import type { GeometryManager } from "../geometry/geometry-manager";
import type {
	StaticObjectLayerArtifact,
	StaticObjectRenderable,
} from "../commit/artifacts";
import type { SceneGraph, SceneNodeId } from "../scene";
import type { OutdoorStaticLayerKind } from "../runtime/scene-interest";
import type { SceneInterestRevision } from "../runtime/scene-availability";

const OUTDOOR_STATIC_MUTATION_LOG_CAPACITY = 256;

interface OutdoorStaticMutationEntry {
	revision: number;
	landblockX: number;
	landblockY: number;
}

interface StaticObjectOwnerRecord<TResourceOwner extends string> {
	readonly isOutdoor: boolean;
	/** Distinct outdoor landblocks touched by this owner's installed nodes. */
	readonly outdoorLandblocks: readonly LandblockOwnerId[];
	readonly nodes: readonly SceneNodeId[];
	readonly resourceOwner: TResourceOwner;
	readonly revision: SceneInterestRevision;
}

/** Aggregate immutable-object ownership counts for runtime diagnostics. */
export interface StaticObjectSystemDiagnostics {
	readonly ownerCount: number;
	readonly nodeCount: number;
}

/** Renderer culling identity for one independently switchable immutable-object cohort. */
export type StaticObjectCullingGroup =
	OutdoorStaticLayerKind | "env-cell-static-residents";

/** Owns immutable object nodes, node-keyed render components, and resource leases. */
export class StaticObjectSystem<
	TOwnerId extends string,
	TResourceOwner extends string = TOwnerId,
> {
	readonly #renderables = new Map<SceneNodeId, StaticObjectRenderable>();
	readonly #owners = new Map<
		TOwnerId,
		StaticObjectOwnerRecord<TResourceOwner>
	>();
	/** Monotonic version incremented whenever non-empty outdoor static geometry commits or evicts. */
	#outdoorStaticRevision = 0;
	/** Fixed-capacity ring log of recent outdoor landblock mutations for spatial cache checks. */
	readonly #outdoorMutationLog: OutdoorStaticMutationEntry[] = Array.from(
		{ length: OUTDOOR_STATIC_MUTATION_LOG_CAPACITY },
		() => ({ revision: 0, landblockX: 0, landblockY: 0 }),
	);
	#outdoorMutationHead = 0;
	#outdoorMutationCount = 0;
	readonly #scene: SceneGraph;
	readonly #geometry: GeometryManager<TResourceOwner>;
	readonly #resourceOwner: (
		owner: TOwnerId,
		revision: SceneInterestRevision,
	) => TResourceOwner;

	constructor(
		scene: SceneGraph,
		geometry: GeometryManager<TResourceOwner>,
		resourceOwner: (
			owner: TOwnerId,
			revision: SceneInterestRevision,
		) => TResourceOwner,
	) {
		this.#scene = scene;
		this.#geometry = geometry;
		this.#resourceOwner = resourceOwner;
	}

	/**
	 * Stage a complete static replacement before retiring the visible revision.
	 *
	 * Geometry identities are revision-scoped, so staged resources never alias the
	 * previous record. A failed publication drops only the staged owner and leaves the old scene
	 * record untouched.
	 */
	replaceObjects(
		ownerId: TOwnerId,
		revision: SceneInterestRevision,
		installSet: StaticObjectLayerArtifact | null,
		cullingGroup: StaticObjectCullingGroup,
	): void {
		const resourceOwner = this.#resourceOwner(ownerId, revision);
		const isOutdoor = cullingGroup !== "env-cell-static-residents";
		const nodes: SceneNodeId[] = [];
		try {
			if (installSet === null) {
				const previous = this.#owners.get(ownerId);
				if (previous) this.#removeRecord(ownerId, previous);
				this.#owners.set(ownerId, {
					isOutdoor,
					outdoorLandblocks: [],
					nodes,
					resourceOwner,
					revision,
				});
				return;
			}
			this.#geometry.reserveKeys(
				resourceOwner,
				installSet.geometry.map(({ key }) => key),
			);
			for (const source of installSet.geometry)
				this.#geometry.upsertGeometry(source);
			const outdoorLandblocks: LandblockOwnerId[] = [];
			for (const object of installSet.objects) {
				const nodeId = this.#scene.createNode({
					...object.placement,
					cullingGroup,
					localBounds: object.localBounds,
					parentId: null,
				});
				this.#renderables.set(nodeId, object.renderable);
				nodes.push(nodeId);
				if (
					isOutdoor &&
					!outdoorLandblocks.includes(object.placement.landblockId)
				) {
					outdoorLandblocks.push(object.placement.landblockId);
				}
			}
			const previous = this.#owners.get(ownerId);
			if (previous) this.#removeRecord(ownerId, previous);
			this.#owners.set(ownerId, {
				isOutdoor,
				outdoorLandblocks,
				nodes,
				resourceOwner,
				revision,
			});
			if (isOutdoor && outdoorLandblocks.length > 0) {
				this.#recordOutdoorLandblockMutations(outdoorLandblocks);
			}
			return;
		} catch (cause) {
			this.#dropStaged(nodes, resourceOwner);
			throw cause;
		}
	}

	/** Remove only the record installed by this exact realization revision. */
	removeExact(ownerId: TOwnerId, revision: SceneInterestRevision): void {
		const record = this.#owners.get(ownerId);
		if (record?.revision === revision) this.#removeRecord(ownerId, record);
	}

	/** Eviction cannot remove a later replacement for the same static owner. */
	evict(ownerId: TOwnerId, revision: SceneInterestRevision): void {
		const record = this.#owners.get(ownerId);
		if (record && record.revision <= revision)
			this.#removeRecord(ownerId, record);
	}

	removeOwner(ownerId: TOwnerId): void {
		const record = this.#owners.get(ownerId);
		if (record) this.#removeRecord(ownerId, record);
	}

	getRenderable(nodeId: SceneNodeId): StaticObjectRenderable | null {
		return this.#renderables.get(nodeId) ?? null;
	}

	/** Monotonic counter incremented on every outdoor static layer commit or eviction. */
	getOutdoorStaticRevision(): number {
		return this.#outdoorStaticRevision;
	}

	/**
	 * Whether any outdoor static geometry mutation after `sinceRevision` intersects a horizontal
	 * scene-space disk. Conservatively returns true if more than `OUTDOOR_STATIC_MUTATION_LOG_CAPACITY`
	 * mutations occurred since `sinceRevision`.
	 */
	hasOutdoorStaticMutationInDisk(
		sinceRevision: number,
		centerSceneX: number,
		centerSceneZ: number,
		radius: number,
	): boolean {
		if (this.#outdoorStaticRevision <= sinceRevision) return false;
		if (this.#outdoorMutationCount === 0) return false;
		const oldestIndex =
			(this.#outdoorMutationHead -
				this.#outdoorMutationCount +
				OUTDOOR_STATIC_MUTATION_LOG_CAPACITY) %
			OUTDOOR_STATIC_MUTATION_LOG_CAPACITY;
		if (this.#outdoorMutationLog[oldestIndex]!.revision > sinceRevision + 1) {
			return true;
		}
		const radiusSquared = radius * radius;
		for (let offset = 0; offset < this.#outdoorMutationCount; offset += 1) {
			const entry =
				this.#outdoorMutationLog[
					(oldestIndex + offset) % OUTDOOR_STATIC_MUTATION_LOG_CAPACITY
				]!;
			if (entry.revision <= sinceRevision) continue;
			const minX = entry.landblockX * OUTDOOR_LANDBLOCK_WORLD_SIZE;
			const maxX = minX + OUTDOOR_LANDBLOCK_WORLD_SIZE;
			const maxZ = -entry.landblockY * OUTDOOR_LANDBLOCK_WORLD_SIZE;
			const minZ = maxZ - OUTDOOR_LANDBLOCK_WORLD_SIZE;
			const clampedX =
				centerSceneX < minX ? minX : centerSceneX > maxX ? maxX : centerSceneX;
			const clampedZ =
				centerSceneZ < minZ ? minZ : centerSceneZ > maxZ ? maxZ : centerSceneZ;
			const dx = centerSceneX - clampedX;
			const dz = centerSceneZ - clampedZ;
			if (dx * dx + dz * dz <= radiusSquared) return true;
		}
		return false;
	}

	/** Return aggregate ownership facts without exposing scene or resource mutation. */
	getDiagnostics(): StaticObjectSystemDiagnostics {
		return { nodeCount: this.#renderables.size, ownerCount: this.#owners.size };
	}

	#recordOutdoorLandblockMutations(
		landblocks: readonly LandblockOwnerId[],
	): void {
		for (const landblockId of landblocks) {
			const coords = getLandblockCoordinates(landblockId);
			this.#outdoorStaticRevision += 1;
			const slot = this.#outdoorMutationLog[this.#outdoorMutationHead]!;
			slot.revision = this.#outdoorStaticRevision;
			slot.landblockX = coords.x;
			slot.landblockY = coords.y;
			this.#outdoorMutationHead =
				(this.#outdoorMutationHead + 1) % OUTDOOR_STATIC_MUTATION_LOG_CAPACITY;
			if (this.#outdoorMutationCount < OUTDOOR_STATIC_MUTATION_LOG_CAPACITY) {
				this.#outdoorMutationCount += 1;
			}
		}
	}

	#removeRecord(
		ownerId: TOwnerId,
		record: StaticObjectOwnerRecord<TResourceOwner>,
	): void {
		for (const nodeId of record.nodes) {
			this.#renderables.delete(nodeId);
			this.#scene.destroyNode(nodeId);
		}
		this.#owners.delete(ownerId);
		this.#geometry.dropOwner(record.resourceOwner);
		if (record.isOutdoor && record.outdoorLandblocks.length > 0) {
			this.#recordOutdoorLandblockMutations(record.outdoorLandblocks);
		}
	}

	#dropStaged(
		nodes: readonly SceneNodeId[],
		resourceOwner: TResourceOwner,
	): void {
		for (const nodeId of nodes) {
			this.#renderables.delete(nodeId);
			this.#scene.destroyNode(nodeId);
		}
		this.#geometry.dropOwner(resourceOwner);
	}
}
