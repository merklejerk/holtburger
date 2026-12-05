import { describe, expect, it, vi } from "vitest";
import type { ClientSelectedEntity } from "../world/selected-entity";
import {
	MAX_ENTITY_TAG_LABEL_LENGTH,
	DEFAULT_ENTITY_TAG_LABEL,
} from "../social/entity-tag-protocol";
import {
	parseClientTagCommand,
	runClientTagCommand,
	type ClientTagExecutionContext,
	type ClientTagStoreActions,
} from "./tag-command";

function selectedWorldEntity(guid: number, name: string): ClientSelectedEntity {
	return {
		guid,
		facts: {
			guid,
			description: { kind: "known", name, wcid: null, mapCategory: "mob" },
		} as unknown as ClientSelectedEntity["facts"],
		presentation: {
			identity: { guid, name },
			generation: 1,
			display: { name },
			placement: { kind: "world" },
		} as unknown as ClientSelectedEntity["presentation"],
	};
}

function selectedInventoryItem(guid: number): ClientSelectedEntity {
	return {
		guid,
		facts: null,
		presentation: null,
	};
}

function createStore(): ClientTagStoreActions & {
	readonly active: Map<number, string>;
} {
	const active = new Map<number, string>();
	return {
		active,
		tagLocal(guid, label) {
			active.set(guid, label);
		},
		untagLocal(guid) {
			return active.delete(guid);
		},
		clearLocal() {
			if (active.size === 0) return false;
			active.clear();
			return true;
		},
		has: (guid) => active.has(guid),
		size: () => active.size,
	};
}

describe("parseClientTagCommand", () => {
	it("parses /tag, /tag <text>, /untag, /untag all, and @ aliases", () => {
		expect(parseClientTagCommand("/tag")).toEqual({
			kind: "tag",
			label: DEFAULT_ENTITY_TAG_LABEL,
		});
		expect(parseClientTagCommand("@TAG   ")).toEqual({
			kind: "tag",
			label: DEFAULT_ENTITY_TAG_LABEL,
		});
		expect(parseClientTagCommand("/tag Kill 1st")).toEqual({
			kind: "tag",
			label: "Kill 1st",
		});
		expect(parseClientTagCommand("/tag clear")).toEqual({
			kind: "tag",
			label: "clear",
		});
		expect(parseClientTagCommand("/untag")).toEqual({ kind: "untag" });
		expect(parseClientTagCommand("@untag all")).toEqual({ kind: "clear" });
		expect(parseClientTagCommand("/untag extra")).toEqual({
			kind: "error",
			message: "Usage: /untag or /untag all.",
		});
		expect(
			parseClientTagCommand(
				`/tag ${"z".repeat(MAX_ENTITY_TAG_LABEL_LENGTH + 1)}`,
			),
		).toEqual({
			kind: "error",
			message: `Tag label must be ${MAX_ENTITY_TAG_LABEL_LENGTH} characters or fewer.`,
		});
		expect(parseClientTagCommand("/tags")).toBeNull();
		expect(parseClientTagCommand("hello")).toBeNull();
	});
});

describe("runClientTagCommand", () => {
	it("shows a warning toast when no entity or a non-world entity is selected", async () => {
		const store = createStore();
		const sendFellowshipChat = vi.fn(async () => undefined);
		const notify = vi.fn();
		const context: ClientTagExecutionContext = {
			readSelected: () => null,
			inParty: () => false,
			tags: store,
			sendFellowshipChat,
			notify,
		};

		expect(await runClientTagCommand("/tag", context)).toBe(true);
		expect(notify).toHaveBeenCalledWith("Select an entity to tag.");
		expect(sendFellowshipChat).not.toHaveBeenCalled();
		expect(store.size()).toBe(0);

		notify.mockClear();
		const inventoryContext: ClientTagExecutionContext = {
			...context,
			readSelected: () => selectedInventoryItem(0x99),
		};
		expect(await runClientTagCommand("/tag Loot", inventoryContext)).toBe(true);
		expect(notify).toHaveBeenCalledWith("Only world entities can be tagged.");
		expect(store.size()).toBe(0);
	});

	it("applies, removes, and clears tags locally without sending fellowship chat when solo", async () => {
		const store = createStore();
		const sendFellowshipChat = vi.fn(async () => undefined);
		const notify = vi.fn();
		const context: ClientTagExecutionContext = {
			readSelected: () => selectedWorldEntity(0x80000010, "Diamond Golem"),
			inParty: () => false,
			tags: store,
			sendFellowshipChat,
			notify,
		};

		expect(await runClientTagCommand("/tag", context)).toBe(true);
		expect(store.active.get(0x80000010)).toBe("!");
		expect(sendFellowshipChat).not.toHaveBeenCalled();

		expect(await runClientTagCommand("/tag Kill 1st", context)).toBe(true);
		expect(store.active.get(0x80000010)).toBe("Kill 1st");

		expect(await runClientTagCommand("/untag", context)).toBe(true);
		expect(store.size()).toBe(0);

		expect(await runClientTagCommand("/tag Mez", context)).toBe(true);
		expect(await runClientTagCommand("/untag all", context)).toBe(true);
		expect(store.size()).toBe(0);
		expect(notify).not.toHaveBeenCalled();
	});

	it("sends fellowship chat directives when in a fellowship instead of mutating locally", async () => {
		const store = createStore();
		const sendFellowshipChat = vi.fn(async () => undefined);
		const notify = vi.fn();
		const context: ClientTagExecutionContext = {
			readSelected: () => selectedWorldEntity(0x80000010, "Diamond Golem"),
			inParty: () => true,
			tags: store,
			sendFellowshipChat,
			notify,
		};

		expect(await runClientTagCommand("/tag", context)).toBe(true);
		expect(sendFellowshipChat).toHaveBeenLastCalledWith(
			"[Tag] [Diamond Golem](0x80000010)",
		);
		expect(store.size()).toBe(0);

		expect(await runClientTagCommand("/tag Focus", context)).toBe(true);
		expect(sendFellowshipChat).toHaveBeenLastCalledWith(
			"[Tag: Focus] [Diamond Golem](0x80000010)",
		);

		// Simulate echoed tag present before untag/clear.
		store.tagLocal(0x80000010, "Focus");
		expect(await runClientTagCommand("/untag", context)).toBe(true);
		expect(sendFellowshipChat).toHaveBeenLastCalledWith(
			"[Untag] [Diamond Golem](0x80000010)",
		);

		expect(await runClientTagCommand("/untag all", context)).toBe(true);
		expect(sendFellowshipChat).toHaveBeenLastCalledWith("[Untag all]");
	});
});
