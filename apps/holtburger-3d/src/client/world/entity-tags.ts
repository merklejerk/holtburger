import type { NormalizedRgbaColor } from "../../lib/frontend-color";
import type { DynamicEntityMirror } from "../../lib/game/runtime/dynamic-entity-feed";
import type {
	ClientLifecycleSessionEvent,
	ClientLifecycleSessionState,
} from "../session/lifecycle-session";
import { parseFellowshipEntityTagMessage } from "../social/entity-tag-protocol";

/** Hard upper bound on concurrently retained entity tags; oldest entry is evicted first. */
export const MAX_ENTITY_TAGS = 64;

/** Theme-resolved colors for tagged entity crest labels and 3D beacons. */
export interface EntityTagColors {
	readonly crestColor: NormalizedRgbaColor;
	readonly beaconColor: NormalizedRgbaColor;
}

/** One active sticky entity tag retained until despawn, fellowship end, or explicit untag. */
export interface EntityTag {
	readonly guid: number;
	readonly label: string;
	/**
	 * Mirror incarnation captured once the entity is observed locally, or null while waiting
	 * for a fellow-tagged out-of-range entity to stream into scope.
	 */
	readonly generation: number | null;
}

export const EMPTY_ENTITY_TAGS: ReadonlyMap<number, EntityTag> = new Map();

/** Narrow session contract needed to track tags across chat, dynamic mirror, party, and lifecycle edges. */
export type EntityTagsSession = {
	readonly mirror: Pick<DynamicEntityMirror, "entityByGuid">;
	state(): Pick<ClientLifecycleSessionState, "playerGuid" | "lifecycle">;
	partySnapshot(): unknown;
	subscribe(listener: (event: ClientLifecycleSessionEvent) => void): () => void;
};

type EntityTagsListener = (tags: ReadonlyMap<number, EntityTag>) => void;

/**
 * Session-lifetime owner for sticky entity tags (both solo and fellowship-synced).
 *
 * Exposes a referentially stable `snapshot()` map so frame-hot overlay consumers perform zero
 * steady-frame allocations when the tag set has not changed.
 */
export class ClientEntityTags {
	readonly #session: EntityTagsSession;
	readonly #unsubscribe: () => void;
	readonly #entries = new Map<number, EntityTag>();
	readonly #listeners = new Set<EntityTagsListener>();
	#snapshot: ReadonlyMap<number, EntityTag> = EMPTY_ENTITY_TAGS;
	#inParty: boolean;
	#characterGuid: number | null;
	#destroyed = false;

	constructor(session: EntityTagsSession) {
		this.#session = session;
		this.#inParty = session.partySnapshot() !== null;
		this.#characterGuid = session.state().playerGuid;
		this.#unsubscribe = session.subscribe((event) => this.#receive(event));
	}

	/** Referentially stable map replaced only when active tags change. */
	snapshot(): ReadonlyMap<number, EntityTag> {
		return this.#snapshot;
	}

	has(guid: number): boolean {
		return this.#entries.has(guid);
	}

	size(): number {
		return this.#entries.size;
	}

	subscribe(listener: EntityTagsListener): () => void {
		this.#listeners.add(listener);
		return () => this.#listeners.delete(listener);
	}

	/** Apply or update a tag directly (used in solo mode and by incoming fellowship tag directives). */
	tagLocal(guid: number, label: string): void {
		if (this.#destroyed) return;
		const normalizedGuid = guid >>> 0;
		if (normalizedGuid === 0) return;
		const generation =
			this.#session.mirror.entityByGuid(normalizedGuid)?.generation ?? null;
		const existing = this.#entries.get(normalizedGuid);
		if (
			existing !== undefined &&
			existing.label === label &&
			existing.generation === generation
		) {
			return;
		}
		// Re-insert so Map iteration order stays ascending by recency for O(1) oldest eviction.
		this.#entries.delete(normalizedGuid);
		this.#entries.set(normalizedGuid, {
			guid: normalizedGuid,
			label,
			generation,
		});
		if (this.#entries.size > MAX_ENTITY_TAGS) {
			const oldestGuid = this.#entries.keys().next().value;
			if (oldestGuid !== undefined) this.#entries.delete(oldestGuid);
		}
		this.#commit();
	}

	/** Remove one entity's tag. Returns true when a tag was removed. */
	untagLocal(guid: number): boolean {
		if (this.#destroyed) return false;
		const removed = this.#entries.delete(guid >>> 0);
		if (removed) this.#commit();
		return removed;
	}

	/** Clear all active tags. Returns true when any tags were removed. */
	clearLocal(): boolean {
		if (this.#destroyed || this.#entries.size === 0) return false;
		this.#entries.clear();
		this.#commit();
		return true;
	}

	destroy(): void {
		if (this.#destroyed) return;
		this.#destroyed = true;
		this.#unsubscribe();
		this.#entries.clear();
		this.#snapshot = EMPTY_ENTITY_TAGS;
		this.#listeners.clear();
	}

	#receive(event: ClientLifecycleSessionEvent): void {
		if (this.#destroyed) return;
		switch (event.type) {
			case "chat": {
				if (
					event.message.kind !== "channel" ||
					event.message.channel !== "fellowship"
				)
					return;
				const parsed = parseFellowshipEntityTagMessage(event.message.message);
				if (parsed === null) return;
				if (parsed.kind === "tag") this.tagLocal(parsed.guid, parsed.label);
				else if (parsed.kind === "untag") this.untagLocal(parsed.guid);
				else this.clearLocal();
				return;
			}
			case "dynamic": {
				this.#receiveDynamic(event.event);
				return;
			}
			case "party-presence": {
				this.#setInParty(event.inParty);
				return;
			}
			case "current-state": {
				const outsideGameplay =
					event.state.lifecycle.kind !== "in-world" &&
					event.state.lifecycle.kind !== "portal-space";
				const characterChanged =
					event.state.localPlayerGuid !== this.#characterGuid;
				this.#characterGuid = event.state.localPlayerGuid;
				const leftParty = this.#inParty && event.state.party === null;
				this.#inParty = outsideGameplay ? false : event.state.party !== null;
				if (outsideGameplay || characterChanged || leftParty) {
					this.clearLocal();
				}
				return;
			}
			case "local-player-established": {
				if (event.identity.playerGuid !== this.#characterGuid) {
					this.#characterGuid = event.identity.playerGuid;
					this.#inParty = false;
					this.clearLocal();
				}
				return;
			}
			case "lifecycle": {
				if (
					event.lifecycle.kind !== "in-world" &&
					event.lifecycle.kind !== "portal-space"
				) {
					this.#inParty = false;
					this.clearLocal();
				}
				return;
			}
			case "exit-requested": {
				this.#inParty = false;
				this.#characterGuid = null;
				this.clearLocal();
				return;
			}
			default:
				return;
		}
	}

	#receiveDynamic(
		event: Extract<ClientLifecycleSessionEvent, { type: "dynamic" }>["event"],
	): void {
		if (this.#entries.size === 0) return;
		switch (event.kind) {
			case "removed": {
				const existing = this.#entries.get(event.guid);
				if (
					existing !== undefined &&
					(existing.generation === null ||
						existing.generation === event.generation)
				) {
					this.#entries.delete(event.guid);
					this.#commit();
				}
				return;
			}
			case "upserted": {
				const guid = event.entity.identity.guid;
				const existing = this.#entries.get(guid);
				if (existing === undefined) return;
				if (existing.generation === null) {
					this.#entries.set(guid, {
						...existing,
						generation: event.entity.generation,
					});
					this.#commit();
				} else if (existing.generation !== event.entity.generation) {
					// GUID was reused by a new incarnation after the tagged entity died or despawned.
					this.#entries.delete(guid);
					this.#commit();
				}
				return;
			}
			case "snapshot": {
				const byGuid = new Map<number, number>();
				for (const entity of event.snapshot.entities) {
					byGuid.set(entity.identity.guid, entity.generation);
				}
				let changed = false;
				for (const [guid, existing] of this.#entries) {
					const generation = byGuid.get(guid);
					if (generation === undefined) {
						// Drop previously-seen entities absent from the replacement snapshot; retain
						// pending out-of-range tags so a fellow's tag in the next room lights up on arrival.
						if (existing.generation !== null) {
							this.#entries.delete(guid);
							changed = true;
						}
					} else if (existing.generation === null) {
						this.#entries.set(guid, { ...existing, generation });
						changed = true;
					} else if (existing.generation !== generation) {
						this.#entries.delete(guid);
						changed = true;
					}
				}
				if (changed) this.#commit();
				return;
			}
			default:
				return;
		}
	}

	#setInParty(nextInParty: boolean): void {
		const leftParty = this.#inParty && !nextInParty;
		this.#inParty = nextInParty;
		if (leftParty) this.clearLocal();
	}

	#commit(): void {
		this.#snapshot =
			this.#entries.size === 0 ? EMPTY_ENTITY_TAGS : new Map(this.#entries);
		for (const listener of this.#listeners) listener(this.#snapshot);
	}
}
