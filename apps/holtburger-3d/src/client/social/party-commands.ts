import { characterLookupName } from "../character/character-name";
import { PARTY_COMMANDS } from "../session/command-catalog";
import type { ClientEntityRead } from "../world/entity-mirror";
import type { ClientSelectedEntity } from "../world/selected-entity";
import type { AllegianceSnapshot } from "./allegiance-state";
import { parseSingleChatEntityMention } from "./chat-entity-links";
import type { ClientPartyState, PartyView } from "./party-state";

/** Parsed `/invite`, `/kick` (alias `/uninvite`), or `/disband` command intent before resolution. */
export type ClientPartyCommand =
	| { readonly kind: "invite"; readonly argument: string | null }
	| { readonly kind: "kick"; readonly argument: string | null }
	| { readonly kind: "disband"; readonly argument: string | null };

/** Resolved player identity ready for party invitation or dismissal. */
interface ResolvedPartyTarget {
	readonly guid: number;
	readonly name: string;
}

/** Dependencies required to execute H3D party chat commands without owning session state. */
export interface ClientPartyCommandContext {
	readonly inWorld: boolean;
	readonly playerName: string | null;
	readonly party: Pick<ClientPartyState, "read" | "invite" | "request">;
	readonly readSelected: () => ClientSelectedEntity | null;
	readonly readEntities: () => ClientEntityRead;
	readonly readOnlineFriends: () => readonly ResolvedPartyTarget[];
	readonly readAllegianceProfile: () => AllegianceSnapshot["profile"];
}

/** Parse `/invite [player]`, `/kick [player]`, `/uninvite [player]`, `/disband`, and `@`-prefixed equivalents. */
export function parseClientPartyCommand(
	text: string,
): ClientPartyCommand | null {
	const match = /^[/@](\S+)(?:\s+([\s\S]*))?$/.exec(text.trim());
	const rawVerb = match?.[1];
	if (match === null || rawVerb === undefined) return null;
	const verb = rawVerb.toLowerCase();
	const rawArg = (match[2] ?? "").trim();
	const argument = rawArg.length > 0 ? rawArg : null;
	if (verb === "invite") return { kind: "invite", argument };
	if (verb === "kick" || verb === "uninvite") return { kind: "kick", argument };
	if (verb === "disband") return { kind: "disband", argument };
	return null;
}

function onlineSocialCandidates(
	context: ClientPartyCommandContext,
	playerGuid: number,
): readonly ResolvedPartyTarget[] {
	const result: ResolvedPartyTarget[] = [];
	for (const friend of context.readOnlineFriends()) {
		if (friend.guid !== playerGuid) result.push(friend);
	}
	const profile = context.readAllegianceProfile();
	if (profile !== null) {
		for (const candidate of [
			profile.monarch,
			profile.patron,
			...profile.directVassals,
		]) {
			if (
				candidate !== null &&
				candidate.online &&
				candidate.guid !== playerGuid
			) {
				result.push({ guid: candidate.guid, name: candidate.name });
			}
		}
	}
	return result;
}

function resolveInviteTarget(
	argument: string | null,
	view: PartyView,
	playerGuid: number,
	context: ClientPartyCommandContext,
): ResolvedPartyTarget {
	if (argument === null) {
		const selected = context.readSelected();
		if (selected === null)
			throw new Error(
				`Select a player or specify a player name. Usage: ${PARTY_COMMANDS.invite.syntax}`,
			);
		if (selected.guid === playerGuid)
			throw new Error("You cannot invite yourself to a party.");
		if (
			selected.facts === null ||
			selected.facts.description.kind === "pending"
		)
			throw new Error(
				"The selected entity's description is not available yet.",
			);
		if (selected.facts.description.mapCategory !== "player")
			throw new Error("Only players can be invited to a party.");
		return { guid: selected.guid, name: selected.facts.description.name };
	}

	const entities = context.readEntities();
	const mention = parseSingleChatEntityMention(argument);
	if (mention !== null) {
		if (mention.guid === playerGuid)
			throw new Error("You cannot invite yourself to a party.");
		if (entities.kind === "current") {
			const record = entities.level.entities.get(mention.guid);
			if (record !== undefined) {
				if (record.description.kind === "pending")
					throw new Error("That entity's description is not available yet.");
				if (record.description.mapCategory !== "player")
					throw new Error("Only players can be invited to a party.");
				return { guid: mention.guid, name: record.description.name };
			}
		}
		const rosterMember = view.party?.members.find(
			(member) => member.guid === mention.guid,
		);
		if (rosterMember !== undefined)
			return { guid: rosterMember.guid, name: rosterMember.name };
		const socialMatch = onlineSocialCandidates(context, playerGuid).find(
			(member) => member.guid === mention.guid,
		);
		if (socialMatch !== undefined) return socialMatch;
		throw new Error(`Unable to find player '${mention.text}' to invite.`);
	}

	const key = characterLookupName(argument);
	if (key.length === 0)
		throw new Error(`Usage: ${PARTY_COMMANDS.invite.syntax}`);
	if (
		context.playerName !== null &&
		characterLookupName(context.playerName) === key
	)
		throw new Error("You cannot invite yourself to a party.");

	if (entities.kind === "current") {
		for (const record of entities.level.entities.values()) {
			if (
				record.description.kind === "known" &&
				record.description.mapCategory === "player" &&
				characterLookupName(record.description.name) === key
			) {
				if (record.guid === playerGuid)
					throw new Error("You cannot invite yourself to a party.");
				return { guid: record.guid, name: record.description.name };
			}
		}
	}

	const rosterMember = view.party?.members.find(
		(member) => characterLookupName(member.name) === key,
	);
	if (rosterMember !== undefined) {
		if (rosterMember.guid === playerGuid)
			throw new Error("You cannot invite yourself to a party.");
		return { guid: rosterMember.guid, name: rosterMember.name };
	}

	const socialMatch = onlineSocialCandidates(context, playerGuid).find(
		(member) => characterLookupName(member.name) === key,
	);
	if (socialMatch !== undefined) return socialMatch;

	throw new Error(`Unable to find player '${argument}' to invite.`);
}

function resolveKickTarget(
	argument: string | null,
	members: NonNullable<PartyView["party"]>["members"],
	playerGuid: number,
	readSelected: () => ClientSelectedEntity | null,
): NonNullable<PartyView["party"]>["members"][number] {
	if (argument === null) {
		const selected = readSelected();
		if (selected === null)
			throw new Error(
				`Select a party member or specify a name. Usage: ${PARTY_COMMANDS.kick.syntax}`,
			);
		if (selected.guid === playerGuid)
			throw new Error("You cannot kick yourself from the party.");
		const member = members.find((entry) => entry.guid === selected.guid);
		if (member === undefined)
			throw new Error("Selected entity is not in your party.");
		return member;
	}

	const mention = parseSingleChatEntityMention(argument);
	if (mention !== null) {
		if (mention.guid === playerGuid)
			throw new Error("You cannot kick yourself from the party.");
		const member = members.find((entry) => entry.guid === mention.guid);
		if (member === undefined)
			throw new Error(`${mention.text} is not in your party.`);
		return member;
	}

	const key = characterLookupName(argument);
	if (key.length === 0) throw new Error(`Usage: ${PARTY_COMMANDS.kick.syntax}`);
	const member = members.find(
		(entry) => characterLookupName(entry.name) === key,
	);
	if (member === undefined)
		throw new Error(`Unable to find party member '${argument}' to kick.`);
	if (member.guid === playerGuid)
		throw new Error("You cannot kick yourself from the party.");
	return member;
}

/** Execute `/invite [player]`, `/kick [player]` (alias `/uninvite`), or `/disband`. Returns true when handled. */
export function runClientPartyCommand(
	message: string,
	context: ClientPartyCommandContext,
): boolean {
	const command = parseClientPartyCommand(message);
	if (command === null) return false;
	const view = context.party.read();
	if (!context.inWorld || view.player === null)
		throw new Error("Party commands require an active character in the world.");

	if (command.kind === "disband") {
		if (command.argument !== null)
			throw new Error(`Usage: ${PARTY_COMMANDS.disband.syntax}`);
		if (view.party === null)
			throw new Error("You are not currently in a party.");
		if (!view.party.capabilities.isLeader)
			throw new Error("Only the party leader can disband the party.");
		if (!view.enabled)
			throw new Error("Wait for the current party action to finish.");
		context.party.request({ kind: "disband" });
		return true;
	}

	if (command.kind === "invite") {
		if (!view.enabled)
			throw new Error("Wait for the current party action to finish.");
		if (view.party !== null) {
			if (!view.party.capabilities.isLeader && !view.party.open)
				throw new Error(
					"Only the party leader can invite players while recruitment is closed.",
				);
			if (!view.party.capabilities.canRecruit)
				throw new Error("Your party is full.");
		} else if (view.preferences === null) {
			throw new Error("Party preferences have not loaded yet.");
		}
		const target = resolveInviteTarget(
			command.argument,
			view,
			view.player,
			context,
		);
		if (view.party?.members.some((member) => member.guid === target.guid))
			throw new Error(`${target.name} is already in your party.`);
		context.party.invite(target.guid, target.name);
		return true;
	}

	if (view.party === null) throw new Error("You are not currently in a party.");
	if (!view.party.capabilities.isLeader)
		throw new Error("Only the party leader can kick members.");
	if (!view.enabled)
		throw new Error("Wait for the current party action to finish.");
	const member = resolveKickTarget(
		command.argument,
		view.party.members,
		view.player,
		context.readSelected,
	);
	if (!member.canManage)
		throw new Error(`Cannot kick ${member.name} from the party.`);
	context.party.request({ kind: "dismiss", target: member.guid });
	return true;
}
