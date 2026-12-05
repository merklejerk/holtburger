import { describe, expect, it, vi } from "vitest";
import type { DynamicEntityView } from "../../lib/game/runtime/dynamic-entity-feed";
import type { ClientLifecycleSessionEvent } from "../session/lifecycle-session";
import {
	ClientEntityTags,
	EMPTY_ENTITY_TAGS,
	MAX_ENTITY_TAGS,
	type EntityTagsSession,
} from "./entity-tags";

function dynamicEntity(guid: number, generation: number): DynamicEntityView {
	return {
		identity: { guid, name: `Entity ${guid}` },
		generation,
	} as unknown as DynamicEntityView;
}

function createFakeSession(initial?: {
	inParty?: boolean;
	playerGuid?: number | null;
	entities?: readonly DynamicEntityView[];
}) {
	const listeners = new Set<(event: ClientLifecycleSessionEvent) => void>();
	const mirrorEntities = new Map<number, DynamicEntityView>();
	for (const entity of initial?.entities ?? []) {
		mirrorEntities.set(entity.identity.guid, entity);
	}
	let inParty = initial?.inParty ?? false;
	let playerGuid: number | null = initial?.playerGuid ?? 1;

	const session: EntityTagsSession = {
		mirror: {
			entityByGuid: (guid) => mirrorEntities.get(guid) ?? null,
		},
		state: () => ({
			playerGuid,
			lifecycle: { kind: "in-world" } as ReturnType<
				EntityTagsSession["state"]
			>["lifecycle"],
		}),
		partySnapshot: () => (inParty ? { name: "Party" } : null),
		subscribe(listener) {
			listeners.add(listener);
			return () => listeners.delete(listener);
		},
	};

	const emit = (event: ClientLifecycleSessionEvent) => {
		for (const listener of listeners) listener(event);
	};

	return {
		session,
		mirrorEntities,
		setInParty: (next: boolean) => {
			inParty = next;
		},
		setPlayerGuid: (next: number | null) => {
			playerGuid = next;
		},
		emit,
	};
}

describe("ClientEntityTags", () => {
	it("supports solo tagging, updating, untagging, clearing, and referential snapshot stability", () => {
		const fake = createFakeSession({
			entities: [dynamicEntity(0x100, 3)],
		});
		const tags = new ClientEntityTags(fake.session);
		const listener = vi.fn();
		tags.subscribe(listener);

		expect(tags.snapshot()).toBe(EMPTY_ENTITY_TAGS);

		tags.tagLocal(0x100, "!");
		const snap1 = tags.snapshot();
		expect(snap1.get(0x100)).toEqual({
			guid: 0x100,
			label: "!",
			generation: 3,
		});
		expect(listener).toHaveBeenCalledTimes(1);

		// Re-applying identical tag preserves referential identity without notifying.
		tags.tagLocal(0x100, "!");
		expect(tags.snapshot()).toBe(snap1);
		expect(listener).toHaveBeenCalledTimes(1);

		// Updating label produces a new snapshot.
		tags.tagLocal(0x100, "Kill 1st");
		expect(tags.snapshot().get(0x100)?.label).toBe("Kill 1st");
		expect(listener).toHaveBeenCalledTimes(2);

		expect(tags.untagLocal(0x100)).toBe(true);
		expect(tags.snapshot()).toBe(EMPTY_ENTITY_TAGS);
		expect(tags.untagLocal(0x100)).toBe(false);

		tags.tagLocal(0x100, "A");
		tags.tagLocal(0x200, "B");
		expect(tags.clearLocal()).toBe(true);
		expect(tags.snapshot()).toBe(EMPTY_ENTITY_TAGS);
		expect(tags.clearLocal()).toBe(false);
		tags.destroy();
	});

	it("parses fellowship chat tag directives and ignores other channels", () => {
		const fake = createFakeSession({
			inParty: true,
			entities: [dynamicEntity(0x80000010, 2)],
		});
		const tags = new ClientEntityTags(fake.session);

		// Non-fellowship channel is ignored.
		fake.emit({
			type: "chat",
			message: {
				kind: "channel",
				channel: "general",
				origin: { kind: "legacy", channelId: 1 },
				sender: "Other",
				speakerKind: "player",
				message: "[Tag: Focus] [Golem](0x80000010)",
			},
		});
		expect(tags.size()).toBe(0);

		// Fellowship tag applies.
		fake.emit({
			type: "chat",
			message: {
				kind: "channel",
				channel: "fellowship",
				origin: { kind: "legacy", channelId: 2 },
				sender: "Leader",
				speakerKind: "player",
				message: "[Tag: Focus] [Golem](0x80000010)",
			},
		});
		expect(tags.snapshot().get(0x80000010)).toEqual({
			guid: 0x80000010,
			label: "Focus",
			generation: 2,
		});

		// Fellowship untag removes.
		fake.emit({
			type: "chat",
			message: {
				kind: "channel",
				channel: "fellowship",
				origin: { kind: "legacy", channelId: 2 },
				sender: "Leader",
				speakerKind: "player",
				message: "[Untag] [Golem](0x80000010)",
			},
		});
		expect(tags.size()).toBe(0);

		// Fellowship default tag + clear.
		fake.emit({
			type: "chat",
			message: {
				kind: "channel",
				channel: "fellowship",
				origin: { kind: "legacy", channelId: 2 },
				sender: "",
				speakerKind: "player",
				message: "[Tag] [Golem](0x80000010)",
			},
		});
		expect(tags.snapshot().get(0x80000010)?.label).toBe("!");

		fake.emit({
			type: "chat",
			message: {
				kind: "channel",
				channel: "fellowship",
				origin: { kind: "legacy", channelId: 2 },
				sender: "Leader",
				speakerKind: "player",
				message: "[Untag all]",
			},
		});
		expect(tags.size()).toBe(0);
		tags.destroy();
	});

	it("binds out-of-range tags on arrival, removes on despawn or GUID reuse, and prunes stale snapshot entries", () => {
		const fake = createFakeSession();
		const tags = new ClientEntityTags(fake.session);

		// Entity 0x50 is not yet in mirror -> generation starts null.
		tags.tagLocal(0x50, "Boss");
		expect(tags.snapshot().get(0x50)?.generation).toBeNull();

		// Portal snapshot without 0x50 preserves pending unbound tag.
		fake.emit({
			type: "dynamic",
			event: {
				kind: "snapshot",
				snapshot: {
					hostTime: { seconds: 10 },
					entities: [dynamicEntity(0x99, 1)],
				},
			},
		});
		expect(tags.has(0x50)).toBe(true);

		// Entity 0x50 arrives -> generation binds to 4.
		fake.emit({
			type: "dynamic",
			event: {
				kind: "upserted",
				entity: dynamicEntity(0x50, 4),
			} as Extract<ClientLifecycleSessionEvent, { type: "dynamic" }>["event"],
		});
		expect(tags.snapshot().get(0x50)?.generation).toBe(4);

		// Upserting a new generation invalidates the stale tag.
		fake.emit({
			type: "dynamic",
			event: {
				kind: "upserted",
				entity: dynamicEntity(0x50, 5),
			} as Extract<ClientLifecycleSessionEvent, { type: "dynamic" }>["event"],
		});
		expect(tags.has(0x50)).toBe(false);

		// Bound tag is removed on entity despawn/death (`removed`).
		fake.mirrorEntities.set(0x60, dynamicEntity(0x60, 7));
		tags.tagLocal(0x60, "!");
		fake.emit({
			type: "dynamic",
			event: { kind: "removed", guid: 0x60, generation: 7 },
		});
		expect(tags.has(0x60)).toBe(false);

		// Bound tag absent from a replacement snapshot is pruned.
		fake.mirrorEntities.set(0x70, dynamicEntity(0x70, 2));
		tags.tagLocal(0x70, "Old room");
		fake.emit({
			type: "dynamic",
			event: {
				kind: "snapshot",
				snapshot: { hostTime: { seconds: 20 }, entities: [] },
			},
		});
		expect(tags.has(0x70)).toBe(false);
		tags.destroy();
	});

	it("clears tags when leaving a fellowship or switching/exiting character, but preserves solo tags on join", () => {
		const fake = createFakeSession({ inParty: false });
		const tags = new ClientEntityTags(fake.session);

		tags.tagLocal(0x10, "Solo");
		// Joining a fellowship preserves solo tags.
		fake.emit({ type: "party-presence", inParty: true, hudPresent: true });
		expect(tags.has(0x10)).toBe(true);

		// Leaving the fellowship clears all tags.
		fake.emit({ type: "party-presence", inParty: false, hudPresent: false });
		expect(tags.size()).toBe(0);

		// Leaving gameplay clears tags, while portal-space keeps them.
		tags.tagLocal(0x20, "Keep");
		fake.emit({
			type: "lifecycle",
			lifecycle: { kind: "portal-space" } as Extract<
				ClientLifecycleSessionEvent,
				{ type: "lifecycle" }
			>["lifecycle"],
		});
		expect(tags.has(0x20)).toBe(true);

		fake.emit({
			type: "lifecycle",
			lifecycle: { kind: "character-selection" } as Extract<
				ClientLifecycleSessionEvent,
				{ type: "lifecycle" }
			>["lifecycle"],
		});
		expect(tags.size()).toBe(0);

		// Leaving gameplay while in a party resets party membership so solo tags on
		// re-entry are not cleared by a subsequent `inParty: false` presence update.
		fake.emit({ type: "party-presence", inParty: true, hudPresent: true });
		fake.emit({
			type: "lifecycle",
			lifecycle: { kind: "character-selection" } as Extract<
				ClientLifecycleSessionEvent,
				{ type: "lifecycle" }
			>["lifecycle"],
		});
		tags.tagLocal(0x25, "Next session solo");
		fake.emit({ type: "party-presence", inParty: false, hudPresent: false });
		expect(tags.has(0x25)).toBe(true);

		// Switching character clears tags.
		tags.tagLocal(0x30, "Char1");
		fake.emit({
			type: "local-player-established",
			identity: { playerGuid: 2 } as Extract<
				ClientLifecycleSessionEvent,
				{ type: "local-player-established" }
			>["identity"],
		});
		expect(tags.size()).toBe(0);
		tags.destroy();
	});

	it("evicts the oldest tag when exceeding capacity", () => {
		const fake = createFakeSession();
		const tags = new ClientEntityTags(fake.session);
		for (let i = 1; i <= MAX_ENTITY_TAGS + 3; i++) {
			tags.tagLocal(i, `Tag ${i}`);
		}
		expect(tags.size()).toBe(MAX_ENTITY_TAGS);
		expect(tags.has(1)).toBe(false);
		expect(tags.has(3)).toBe(false);
		expect(tags.has(4)).toBe(true);
		expect(tags.has(MAX_ENTITY_TAGS + 3)).toBe(true);
		tags.destroy();
	});
});
