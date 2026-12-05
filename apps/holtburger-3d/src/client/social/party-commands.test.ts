import { describe, expect, it, vi } from "vitest";
import type {
	ClientEntityFacts,
	ClientEntityRead,
} from "../world/entity-mirror";
import type { ClientSelectedEntity } from "../world/selected-entity";
import type { AllegianceSnapshot } from "./allegiance-state";
import {
	parseClientPartyCommand,
	runClientPartyCommand,
	type ClientPartyCommandContext,
} from "./party-commands";
import type { PartyAction, PartyView } from "./party-state";

function entityFacts(
	guid: number,
	name: string | null,
	mapCategory: "player" | "mob" | "npc" = "player",
): ClientEntityFacts {
	return {
		guid,
		nearby: null,
		description:
			name === null
				? { kind: "pending" }
				: {
						kind: "known",
						name,
						stackCount: null,
						cooldown: null,
						structure: { current: null, max: null },
						icon: { base: null, overlay: null, underlay: null, uiEffects: 0 },
						itemType: 0,
						mapCategory,
						equipLocations: null,
						hasAlternateEquipSide: false,
						useCapability: "unavailable",
						builtInSpell: null,
						consumable: null,
						objectFlags: 0,
						wcid: null,
						equipmentCantrip: null,
						healthQuery: "eligible",
					},
		location: { kind: "none" },
		summon: null,
		ownedByPlayer: false,
		canPickUp: false,
		worldContainerContent: false,
		canReceiveGive: false,
		canTrade: false,
		canOfferTrade: false,
		vendorSale: null,
		lockTool: null,
		isLocked: null,
		salvage: { kind: "ineligible", reason: "" },
		scenePlacement: "available",
		targeting: "creature",
		isHostile: false,
		corpse: null,
		health: null,
		storage: { kind: "not-established" },
	};
}

function createFixture(
	overrides: {
		inWorld?: boolean;
		view?: Partial<PartyView>;
		selected?: ClientSelectedEntity | null;
		entities?: readonly ClientEntityFacts[];
		friends?: readonly {
			readonly guid: number;
			readonly name: string;
			readonly online: boolean;
		}[];
		allegiance?: AllegianceSnapshot["profile"];
	} = {},
) {
	const baseView: PartyView = {
		party: {
			name: "Raid",
			leader: 1,
			shareXp: true,
			evenShare: true,
			open: false,
			locked: false,
			capabilities: {
				isLeader: true,
				canRecruit: true,
				canChangeOpenness: true,
			},
			members: [
				{ guid: 1, name: "Hero", level: 50, canManage: false },
				{ guid: 2, name: "Best Friend", level: 48, canManage: true },
			],
		},
		preferences: { shareXp: true, shareLoot: false, ignoreRequests: false },
		player: 1,
		suggestedName: "Hero's Party",
		createPrompt: null,
		enabled: true,
		pending: false,
		...overrides.view,
	};
	const invite = vi.fn<(target: number, name?: string | null) => void>();
	const request = vi.fn<(action: PartyAction) => void>();
	const entityMap = new Map<number, ClientEntityFacts>(
		(overrides.entities ?? []).map((record) => [record.guid, record]),
	);
	const entitiesRead: ClientEntityRead = {
		kind: "current",
		level: {
			entities: entityMap,
			playerGuid: baseView.player,
			player: { pyrealBalance: null, burden: null, aetheriaActivation: null },
			worldContainer: { kind: "closed" },
			projectileSupply: { kind: "not-applicable" },
			revision: 1,
		},
	};
	const friends = overrides.friends ?? [];
	const context: ClientPartyCommandContext = {
		inWorld: overrides.inWorld ?? true,
		playerName: "Hero",
		party: {
			read: () => baseView,
			invite,
			request,
		},
		readSelected: () => overrides.selected ?? null,
		readEntities: () => entitiesRead,
		readOnlineFriends: () =>
			friends
				.filter((member) => member.online)
				.map(({ guid, name }) => ({ guid, name })),
		readAllegianceProfile: () => overrides.allegiance ?? null,
	};
	return { context, invite, request };
}

describe("parseClientPartyCommand", () => {
	it("parses /invite, /kick, /uninvite, and @ equivalents with optional multi-word names", () => {
		expect(parseClientPartyCommand("/invite")).toEqual({
			kind: "invite",
			argument: null,
		});
		expect(parseClientPartyCommand("  @INVITE   Best Friend  ")).toEqual({
			kind: "invite",
			argument: "Best Friend",
		});
		expect(parseClientPartyCommand("/kick")).toEqual({
			kind: "kick",
			argument: null,
		});
		expect(parseClientPartyCommand("@uninvite Best Friend")).toEqual({
			kind: "kick",
			argument: "Best Friend",
		});
		expect(parseClientPartyCommand("/invite [Amy](0x50000003)")).toEqual({
			kind: "invite",
			argument: "[Amy](0x50000003)",
		});
		expect(parseClientPartyCommand("@DISBAND")).toEqual({
			kind: "disband",
			argument: null,
		});
	});

	it("leaves unrelated commands and ordinary speech untouched", () => {
		expect(parseClientPartyCommand("invite Bob")).toBeNull();
		expect(parseClientPartyCommand("/party hello")).toBeNull();
		expect(parseClientPartyCommand("/invited Bob")).toBeNull();
	});
});

describe("runClientPartyCommand (/invite)", () => {
	it("invites the selected player when called without arguments, both in a party and solo", () => {
		const target = entityFacts(3, "Amy", "player");
		const inParty = createFixture({
			selected: { guid: 3, facts: target, presentation: null },
			entities: [target],
		});
		expect(runClientPartyCommand("/invite", inParty.context)).toBe(true);
		expect(inParty.invite).toHaveBeenCalledExactlyOnceWith(3, "Amy");

		const solo = createFixture({
			view: { party: null },
			selected: { guid: 3, facts: target, presentation: null },
			entities: [target],
		});
		expect(runClientPartyCommand("/invite", solo.context)).toBe(true);
		expect(solo.invite).toHaveBeenCalledExactlyOnceWith(3, "Amy");
	});

	it("resolves player names across nearby entities, online friends, online allegiance, and entity mentions", () => {
		const nearby = entityFacts(3, "Nearby Mage", "player");
		const f = createFixture({
			entities: [nearby],
			friends: [
				{ guid: 4, name: "+Online Friend", online: true },
				{ guid: 5, name: "Offline Friend", online: false },
			],
			allegiance: {
				name: "Order",
				rank: 1,
				totalMembers: 3,
				totalDescendants: 1,
				monarch: {
					guid: 6,
					name: "High Monarch",
					title: null,
					rank: 10,
					level: 275,
					online: true,
					contributedXp: 0,
				},
				patron: null,
				selfMember: null,
				directVassals: [
					{
						guid: 7,
						name: "Offline Vassal",
						title: null,
						rank: 1,
						level: 50,
						online: false,
						contributedXp: 0,
					},
				],
			},
		});

		expect(runClientPartyCommand("/invite nearby mage", f.context)).toBe(true);
		expect(runClientPartyCommand("/invite online friend", f.context)).toBe(
			true,
		);
		expect(runClientPartyCommand("/invite high monarch", f.context)).toBe(true);
		expect(runClientPartyCommand("/invite [Nearby Mage](0x3)", f.context)).toBe(
			true,
		);
		expect(
			runClientPartyCommand("/invite [+Online Friend](0x4)", f.context),
		).toBe(true);

		expect(f.invite.mock.calls).toEqual([
			[3, "Nearby Mage"],
			[4, "+Online Friend"],
			[6, "High Monarch"],
			[3, "Nearby Mage"],
			[4, "+Online Friend"],
		]);

		expect(() =>
			runClientPartyCommand("/invite Offline Friend", f.context),
		).toThrow("Unable to find player 'Offline Friend' to invite.");
		expect(() =>
			runClientPartyCommand("/invite Offline Vassal", f.context),
		).toThrow("Unable to find player 'Offline Vassal' to invite.");
	});

	it("reports clear errors for invalid selections, non-players, self, duplicates, and permissions", () => {
		const monster = entityFacts(9, "Drudge Skulker", "mob");
		const pending = entityFacts(10, null, "player");
		const other = entityFacts(3, "Amy", "player");

		expect(() =>
			runClientPartyCommand("/invite", createFixture().context),
		).toThrow(
			"Select a player or specify a player name. Usage: /invite [player]",
		);
		expect(() =>
			runClientPartyCommand(
				"/invite",
				createFixture({
					selected: {
						guid: 1,
						facts: entityFacts(1, "Hero"),
						presentation: null,
					},
				}).context,
			),
		).toThrow("You cannot invite yourself to a party.");
		expect(() =>
			runClientPartyCommand("/invite Hero", createFixture().context),
		).toThrow("You cannot invite yourself to a party.");
		expect(() =>
			runClientPartyCommand(
				"/invite",
				createFixture({
					selected: { guid: 9, facts: monster, presentation: null },
				}).context,
			),
		).toThrow("Only players can be invited to a party.");
		expect(() =>
			runClientPartyCommand(
				"/invite [Drudge Skulker](0x9)",
				createFixture({ entities: [monster] }).context,
			),
		).toThrow("Only players can be invited to a party.");
		expect(() =>
			runClientPartyCommand(
				"/invite",
				createFixture({
					selected: { guid: 10, facts: pending, presentation: null },
				}).context,
			),
		).toThrow("The selected entity's description is not available yet.");
		expect(() =>
			runClientPartyCommand("/invite Best Friend", createFixture().context),
		).toThrow("Best Friend is already in your party.");
		expect(() =>
			runClientPartyCommand(
				"/invite Amy",
				createFixture({
					entities: [other],
					view: {
						party: {
							name: "Raid",
							leader: 2,
							shareXp: true,
							evenShare: true,
							open: false,
							locked: false,
							capabilities: {
								isLeader: false,
								canRecruit: false,
								canChangeOpenness: false,
							},
							members: [
								{ guid: 1, name: "Hero", level: 50, canManage: false },
								{ guid: 2, name: "Leader", level: 50, canManage: false },
							],
						},
					},
				}).context,
			),
		).toThrow(
			"Only the party leader can invite players while recruitment is closed.",
		);
		expect(() =>
			runClientPartyCommand(
				"/invite Amy",
				createFixture({
					entities: [other],
					view: {
						party: {
							name: "Full Party",
							leader: 1,
							shareXp: true,
							evenShare: true,
							open: true,
							locked: false,
							capabilities: {
								isLeader: true,
								canRecruit: false,
								canChangeOpenness: true,
							},
							members: [{ guid: 1, name: "Hero", level: 50, canManage: false }],
						},
					},
				}).context,
			),
		).toThrow("Your party is full.");
		expect(() =>
			runClientPartyCommand(
				"/invite Amy",
				createFixture({
					entities: [other],
					view: { party: null, preferences: null },
				}).context,
			),
		).toThrow("Party preferences have not loaded yet.");
	});
});

describe("runClientPartyCommand (/kick and /uninvite)", () => {
	it("kicks by selected member (even without world facts), by name, or by entity mention", () => {
		const bySelected = createFixture({
			selected: { guid: 2, facts: null, presentation: null },
		});
		expect(runClientPartyCommand("/kick", bySelected.context)).toBe(true);
		expect(bySelected.request).toHaveBeenCalledExactlyOnceWith({
			kind: "dismiss",
			target: 2,
		});

		const byName = createFixture();
		expect(runClientPartyCommand("/uninvite best friend", byName.context)).toBe(
			true,
		);
		expect(byName.request).toHaveBeenCalledExactlyOnceWith({
			kind: "dismiss",
			target: 2,
		});

		const byMention = createFixture();
		expect(
			runClientPartyCommand("@kick [Best Friend](0x2)", byMention.context),
		).toBe(true);
		expect(byMention.request).toHaveBeenCalledExactlyOnceWith({
			kind: "dismiss",
			target: 2,
		});
	});

	it("reports clear errors when not in a party, not leader, targeting self, or targeting non-members", () => {
		expect(() =>
			runClientPartyCommand(
				"/kick",
				createFixture({ view: { party: null } }).context,
			),
		).toThrow("You are not currently in a party.");
		expect(() =>
			runClientPartyCommand(
				"/kick Best Friend",
				createFixture({
					view: {
						party: {
							name: "Raid",
							leader: 2,
							shareXp: true,
							evenShare: true,
							open: true,
							locked: false,
							capabilities: {
								isLeader: false,
								canRecruit: true,
								canChangeOpenness: false,
							},
							members: [
								{ guid: 1, name: "Hero", level: 50, canManage: false },
								{ guid: 2, name: "Best Friend", level: 48, canManage: false },
							],
						},
					},
				}).context,
			),
		).toThrow("Only the party leader can kick members.");
		expect(() =>
			runClientPartyCommand("/kick", createFixture().context),
		).toThrow("Select a party member or specify a name. Usage: /kick [player]");
		expect(() =>
			runClientPartyCommand(
				"/kick",
				createFixture({
					selected: { guid: 1, facts: null, presentation: null },
				}).context,
			),
		).toThrow("You cannot kick yourself from the party.");
		expect(() =>
			runClientPartyCommand("/kick Hero", createFixture().context),
		).toThrow("You cannot kick yourself from the party.");
		expect(() =>
			runClientPartyCommand(
				"/kick",
				createFixture({
					selected: { guid: 99, facts: null, presentation: null },
				}).context,
			),
		).toThrow("Selected entity is not in your party.");
		expect(() =>
			runClientPartyCommand("/kick Stranger", createFixture().context),
		).toThrow("Unable to find party member 'Stranger' to kick.");
		expect(() =>
			runClientPartyCommand("/kick [Stranger](0x99)", createFixture().context),
		).toThrow("Stranger is not in your party.");
	});
});

describe("runClientPartyCommand (/disband)", () => {
	it("requests party disband confirmation for the party leader", () => {
		const f = createFixture();
		expect(runClientPartyCommand("/disband", f.context)).toBe(true);
		expect(f.request).toHaveBeenCalledExactlyOnceWith({ kind: "disband" });
	});

	it("rejects extra arguments, non-members, non-leaders, and busy state", () => {
		expect(() =>
			runClientPartyCommand("/disband now", createFixture().context),
		).toThrow("Usage: /disband");
		expect(() =>
			runClientPartyCommand(
				"/disband",
				createFixture({ view: { party: null } }).context,
			),
		).toThrow("You are not currently in a party.");
		expect(() =>
			runClientPartyCommand(
				"/disband",
				createFixture({
					view: {
						party: {
							name: "Raid",
							leader: 2,
							shareXp: true,
							evenShare: true,
							open: true,
							locked: false,
							capabilities: {
								isLeader: false,
								canRecruit: true,
								canChangeOpenness: false,
							},
							members: [
								{ guid: 1, name: "Hero", level: 50, canManage: false },
								{ guid: 2, name: "Best Friend", level: 48, canManage: false },
							],
						},
					},
				}).context,
			),
		).toThrow("Only the party leader can disband the party.");
		expect(() =>
			runClientPartyCommand(
				"/disband",
				createFixture({ view: { enabled: false } }).context,
			),
		).toThrow("Wait for the current party action to finish.");
	});
});
