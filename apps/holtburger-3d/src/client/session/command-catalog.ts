import type { RecallDestination } from "./host-contract";
import { CHAT_CHANNEL_DESTINATIONS } from "../social/chat-compose";

/** Display facts shared by the help index and targeted help. */
export interface CommandHelp {
	/** Canonical invocation including documented parameters. */
	readonly syntax: string;
	/** Short explanation also shown by command completion. */
	readonly description: string;
	/** Additional paragraphs used only by targeted help. */
	readonly details: readonly string[];
}

/** App-owned command discovery; execution and argument validation stay with existing handlers. */
export interface ClientCommandDefinition extends CommandHelp {
	/** Canonical prefix-free invocation followed by accepted aliases, including fixed command paths. */
	readonly invocations: readonly [string, ...string[]];
}

/** Compute the help syntax once from the same names used by completion and alias lookup. */
function invocation(
	invocations: ClientCommandDefinition["invocations"],
	parameters: string,
): Pick<ClientCommandDefinition, "invocations" | "syntax"> {
	return {
		invocations,
		syntax: `/${invocations[0]}${parameters === "" ? "" : ` ${parameters}`}`,
	};
}

export const PARTY_COMMANDS = {
	invite: {
		...invocation(["invite"], "[player]"),
		description:
			"Invite a player by name or your selected player to your party.",
		details: [
			"Uses your selected player when no name is given. Example: /invite Best Friend.",
			"If you are not in a party, opens Create Party and sends the invitation once the party is created.",
			"Name lookup checks nearby players, online friends, and online allegiance members. Entity mentions and %s are also accepted.",
		],
	},
	kick: {
		...invocation(["kick", "uninvite"], "[player]"),
		description:
			"Dismiss a party member by name or your selected party member.",
		details: [
			"Requires party leadership and asks for confirmation. Uses your selected party member when no name is given. Example: /kick Best Friend.",
			"Matches any member on your current party roster, even out of visual range.",
		],
	},
	disband: {
		...invocation(["disband"], ""),
		description: "Disband your party for every member after confirmation.",
		details: ["Requires party leadership."],
	},
} satisfies Record<string, ClientCommandDefinition>;

export const DEATH_COMMANDS = {
	corpse: {
		...invocation(["corpse"], ""),
		description: "Show the saved last outdoor death location.",
		details: [
			"The saved location does not confirm that a corpse remains or still holds items. Click its coordinates in interactive chat history to set a map pin.",
		],
	},
	corpses: {
		...invocation(["corpses"], ""),
		description: "List approximate deaths observed this session.",
		details: [
			"Locations are approximate samples and may be stale or reflect a later position. They do not confirm that corpses or items remain. History is cleared when the character session ends.",
		],
	},
	permit: {
		...invocation(["permit"], "<player>"),
		description: "Grant access to your corpse.",
		details: ["Example: /permit Best Friend"],
	},
	unpermit: {
		...invocation(["unpermit"], "<player>"),
		description: "Revoke corpse access you granted.",
		details: ["Example: /unpermit Best Friend"],
	},
	consent: {
		...invocation(["consent"], "<operation> [player]"),
		description: "Manage corpse permissions received from other players.",
		details: [
			"/consent on or off accepts or declines incoming permission grants.",
			"/consent who lists permissions other players granted you.",
			"/consent remove <player> discards one received permission.",
			"/consent clear discards all received permissions.",
		],
	},
	die: {
		...invocation(["die", "rip"], ""),
		description: "Kill your character after confirmation.",
		details: [
			"You may drop items and accrue a vitae penalty. Cancel the confirmation to keep playing.",
		],
	},
} satisfies Record<string, ClientCommandDefinition>;

export const RECALL_COMMANDS: Record<
	RecallDestination,
	ClientCommandDefinition
> = {
	lifestone: {
		...invocation(["lifestone", "lif", "ls"], ""),
		description: "Return to your bound lifestone.",
		details: [],
	},
	marketplace: {
		...invocation(["marketplace", "mar", "mp"], ""),
		description: "Recall to the marketplace.",
		details: [],
	},
	"pk-arena": {
		...invocation(["pkarena", "pka"], ""),
		description: "Recall to the PK arena.",
		details: [],
	},
	"pk-lite-arena": {
		...invocation(["pklarena", "pla"], ""),
		description: "Recall to the PK Lite arena.",
		details: [],
	},
	house: {
		...invocation(
			["house recall", "hou recall", "house re", "hou re", "hor", "hr"],
			"",
		),
		description: "Recall to your house.",
		details: [],
	},
	"allegiance-housing": {
		...invocation(
			[
				"house mansion_recall",
				"house alleg_recall",
				"house ma",
				"hou mansion_recall",
				"hou alleg_recall",
				"hou ma",
				"hom",
				"hoa",
			],
			"",
		),
		description: "Recall to allegiance housing.",
		details: [],
	},
	"allegiance-hometown": {
		...invocation(
			["allegiance hometown", "allegiance ho", "all hometown", "all ho"],
			"",
		),
		description: "Recall to the allegiance hometown.",
		details: [],
	},
};

export const HELP_COMMAND: ClientCommandDefinition = {
	...invocation(["help", "?"], "[command]"),
	description: "List commands or show help for one command.",
	details: [
		"Examples: /help corpse, /help permit, /? consent. Commands accept either / or @.",
	],
};

export const LOCAL_COMMANDS = {
	scan: {
		...invocation(["scan"], "<name>"),
		description: "Select the nearby entity with the best name match.",
		details: [
			"Example: /scan diamond golem. Abbreviations work too. The best name match wins; equally good matches select the nearest.",
			"Searches nearby creatures and objects regardless of Nearby panel filters or camera direction. If nothing matches, prints No entity found and keeps your current selection.",
		],
	},
	tag: {
		...invocation(["tag"], "[text]"),
		description:
			"Highlight the selected world entity locally or for your party.",
		details: [
			"Uses ! when called without text, or displays your custom label above the entity with a colored beacon. When in a party, sends a fellowship chat tag that other Holtburger clients highlight automatically; when solo, highlights locally without sending chat.",
			"Tags stay active until the entity despawns or dies, your party ends, or you clear them with /untag or /untag all.",
		],
	},
	untag: {
		...invocation(["untag"], "[all]"),
		description:
			"Remove the tag on the selected entity, or clear all active tags.",
		details: [
			"Use /untag with a tagged entity selected to remove its tag, or /untag all to clear every active tag. Broadcasts to fellowship chat when in a party.",
		],
	},
	uiShowcase: {
		...invocation(["ui-showcase"], ""),
		description: "Toggle hidden HUD previews without layout controls.",
		details: [
			"Temporary preview for screenshots; does not change saved HUD settings.",
		],
	},
	hideui: {
		...invocation(["hideui"], ""),
		description: "Hide or restore the 2D HUD.",
		details: [
			"Hides 2D HUD panels and viewport indicators for clean screenshots without changing saved layout settings. Press the Hide / show UI shortcut or Escape to restore.",
		],
	},
	version: {
		...invocation(["version"], ""),
		description: "Show the client version and build revision.",
		details: [
			"Reports the frontend build identity. Development builds describe the source checkout when Vite started.",
		],
	},
	clear: {
		...invocation(["clear"], ""),
		description: "Clear all lines from the local chat buffer.",
		details: [
			"Removes displayed chat history locally without sending anything to the game server.",
		],
	},
	fps: {
		...invocation(["fps"], ""),
		description: "Toggle the FPS HUD.",
		details: [
			"Saves the same preference as Show FPS in settings. Hidden by default.",
		],
	},
	logopolis: {
		...invocation(["logopolis"], ""),
		description: "???",
		details: [],
	},
	assets: {
		...invocation(["assets"], "[retry]"),
		description: "Print the active asset location.",
		details: [
			"Shows the location selected for this launch, including temporary command-line overrides. This command does not change asset sources.",
			"Use /assets retry to retry failed presentation content without reconnecting. Replacing mounted archives still requires restarting with the repaired asset location.",
		],
	},
	fillComponents: {
		...invocation(["fillcomps"], "[category] [pyreal budget]"),
		description: "Queue components up to your saved targets at an open vendor.",
		details: [
			"Use Trade to buy the queued components. A budget caps the additional pyreal cost.",
			"Use /fillcomps clear to reset this character's saved targets. To edit individual targets, open the Fill Components menu and choose Configure.",
		],
	},
	api: {
		...invocation(
			["api"],
			"[status|on [port]|off|pause|resume|clear|mute [on|off]|prompt|say <message>]",
		),
		description:
			"Toggle, inspect, pause/resume, clear overlays, mute chimes, message, or copy an agent prompt for the Live API.",
		details: [
			"/api or /api status shows whether the localhost Live API is active, its endpoint, pause state, and audio mute state.",
			"/api on [port] starts the localhost Live API HTTP/WS server for this session (defaulting to your configured port or an ephemeral port).",
			"/api off stops the localhost Live API HTTP/WS server for this session without changing saved settings.",
			"/api pause immediately stops active automation steering/combat and blocks further automation commands while keeping passive HUD feedback active.",
			"/api resume re-enables automation commands.",
			"/api clear clears all active Live API 3D world markers and entity callouts.",
			"/api mute [on|off] toggles or sets session-local muting for Live API audio cues.",
			"/api prompt copies a one-line starter prompt with your live endpoint to the clipboard.",
			"/api say <message> (alias: /bot <message>) sends a local message to connected Live API clients without transmitting to the game server.",
		],
	},
	bot: {
		...invocation(["bot"], "<message>"),
		description: "Send a local message to connected Live API clients.",
		details: [
			"Shorthand alias for /api say <message>. Delivered locally as an automation user-message event and never sent to the game server.",
		],
	},
	plugin: {
		...invocation(
			["plugin"],
			"[list|reload <id>|action <pluginId> <actionId>]",
		),
		description:
			"List installed plugins, hot-reload a plugin, or trigger a plugin action.",
		details: [
			"/plugin or /plugin list prints installed plugins and their runtime status.",
			"/plugin reload <id> restarts or reloads a plugin (preserving devState for linked dev folders).",
			"/plugin action <pluginId> <actionId> triggers one manifest-declared plugin action.",
		],
	},
	waypoint: {
		...invocation(["waypoint", "wp"], "[coordinates|clear]"),
		description: "Show, set, or clear your map waypoint.",
		details: [
			"Example: @waypoint 42.3N, 12.7E. Use @waypoint clear to remove the pin.",
		],
	},
	loc: {
		...invocation(["loc"], ""),
		description: "Print and copy player and camera locations.",
		details: [
			"Reports cells, positions, and orientations in their coordinate frames. The report remains in chat if copying to the clipboard fails.",
		],
	},
	copyent: {
		...invocation(["copyent"], ""),
		description: "Copy the selected entity's debugging report.",
		details: [
			"Select a world or inventory entity, then use /copyent to copy JSON containing the client build, entity facts, and available host presentation data. Unavailable facts or presentation are null; this is not a complete server entity dump.",
			"The full report is printed locally in chat if clipboard copying fails.",
		],
	},
} satisfies Record<string, ClientCommandDefinition>;

export const CHAT_COMMANDS = {
	tell: {
		...invocation(["tell", "t"], "<player>, <message>"),
		description: "Send a private message to a player by name.",
		details: [
			"Example: /tell Some Player, hello. A comma ends the name; selection never changes this route.",
		],
	},
	tellselected: {
		...invocation(["tellselected", "ts"], "<message>"),
		description: "Tell the selected player or NPC.",
		details: [
			"Snapshots the selected recipient. Players use long-distance tells; NPCs use nearby direct dialogue. Example: select a professor, then /ts level 1.",
		],
	},
	reply: {
		...invocation(["reply", "r"], "<message>"),
		description: "Reply to the last incoming addressable teller.",
		details: [
			"An NPC tell can replace the previous player reply target. Check the destination preview before sending.",
		],
	},
	retell: {
		...invocation(["retell", "rt"], "<message>"),
		description: "Tell your last outgoing recipient again.",
		details: [
			"Remembers player or NPC recipients from the picker, /tell, /ts, and /reply. A later delivery failure does not clear this recipient.",
		],
	},
	say: {
		...invocation(["say"], "<message>"),
		description: "Send local speech for this message.",
		details: [],
	},
	emote: {
		...invocation(["emote"], "<message>"),
		description: "Describe an action in local chat. Shortcut: :<message>.",
		details: [],
	},
} satisfies Record<string, ClientCommandDefinition>;

function channelCommand(
	entry: (typeof CHAT_CHANNEL_DESTINATIONS)[number],
): ClientCommandDefinition {
	return {
		...invocation(
			[
				entry.aliases[0],
				...entry.aliases.slice(1),
				...(entry.channel === "allegiance-broadcast"
					? ["allegiance broadcast"]
					: []),
			],
			"<message>",
		),
		description: `Send to ${entry.label}.`,
		details: [
			"Destination commands override only this message; the picker choice remains unchanged. ACE enforces membership and permissions.",
		],
	};
}

export const SOUL_EMOTE_HELP: CommandHelp = {
	syntax: "*<emote>*",
	description: "Perform a local soul emote, such as *wave*.",
	details: [
		"Type * to discover emotes. Tab or Enter accepts a suggestion; Enter submits the completed command. Local speech can include gestures: Hello *wave*. Explicit tell/channel and /emote bodies remain literal. Hold the Open emotes binding to browse social shortcuts; release to dismiss, and click, Space, or Enter to select. The binding is rebindable in input settings. The Emotes HUD button also opens the wheel. Recent saves queued attempts on this local user profile, shared across characters and servers.",
	],
};

/** Channel identities retain non-invocable help topics without inventing executable aliases. */
export const CHANNEL_COMMANDS = CHAT_CHANNEL_DESTINATIONS.map((entry) => ({
	...channelCommand(entry),
	channel: entry.channel,
}));

/** One discovery catalog for supported command names; soul-emote syntax is a separate help entry. */
export const CLIENT_COMMANDS: readonly ClientCommandDefinition[] = [
	HELP_COMMAND,
	...Object.values(CHAT_COMMANDS),
	...CHANNEL_COMMANDS,
	...Object.values(PARTY_COMMANDS),
	...Object.values(DEATH_COMMANDS),
	...Object.values(RECALL_COMMANDS),
	...Object.values(LOCAL_COMMANDS),
];
